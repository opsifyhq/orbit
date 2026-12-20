import { Archive, ArchiveRestore, Boxes, ChevronRight, Rocket, ScrollText, Square, Trash2 } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Card } from "@/components/ui/card";
import { EmptyState } from "@/components/ui/empty-state";
import { Section } from "@/components/ui/section";
import { Segmented } from "@/components/ui/segmented";
import { Skeleton } from "@/components/ui/skeleton";
import { Status } from "@/components/ui/status";
import type { useWorkerLaunches } from "@/lib/queries";
import { launchEndActions, type LaunchView } from "@/lib/run-controls";
import type { WorkerLaunch } from "@/lib/types";
import { formatDateTime, relativeTime } from "@/lib/utils";
import { launchErrorParts } from "@/lib/worker-launches";
import { errorMessage } from "@orbit/api-client";

import { ImageRef, isActive, launchStatusMeta, targetLabel } from "./shared";
import { hasPermission } from "@/lib/access";

/** The launcher's error as one sentence, with its own words a click away. */
function LaunchError({ error }: { error: string }) {
  const parts = launchErrorParts(error);
  return (
    <div className="space-y-1.5 pt-0.5">
      <p className="break-words text-[13px] text-destructive">{parts.summary}</p>
      {parts.detail && parts.detail !== parts.summary ? (
        <details className="group text-[13px]">
          <summary className="inline-flex min-h-8 cursor-pointer list-none items-center gap-1 rounded-md pr-2 font-medium text-muted-foreground hover:text-foreground [&::-webkit-details-marker]:hidden">
            <ChevronRight className="h-3.5 w-3.5 transition-transform group-open:rotate-90" aria-hidden />
            Launcher output
          </summary>
          <pre className="code-block mt-1 max-h-48 whitespace-pre-wrap text-xs [overflow-wrap:anywhere]" tabIndex={0}>
            {parts.detail}
          </pre>
        </details>
      ) : null}
    </div>
  );
}

function LaunchRow({
  item,
  permissions,
  relaunching,
  stopping,
  ending,
  onLogs,
  onStop,
  onRelaunch,
  onBootstrap,
  launcher,
  onArchive,
  onRestore,
  onDelete,
}: {
  item: WorkerLaunch;
  permissions: readonly string[] | undefined;
  relaunching: boolean;
  stopping: boolean;
  ending: boolean;
  onLogs: () => void;
  onStop: () => void;
  onRelaunch: () => void;
  onBootstrap?: () => void;
  /** Whether ORBIT can start workers itself. Undefined while that is not known yet. */
  launcher?: boolean;
  onArchive: () => void;
  onRestore: () => void;
  onDelete: () => void;
}) {
  const active = isActive(item);
  // Stop, bootstrap, launch again, archive, restore and delete need settings:write.
  const canManage = hasPermission(permissions, "settings:write");
  const canRestore = Boolean(item.archivedAt) && canManage;
  const end = launchEndActions(item, permissions);
  const relaunchRequired = item.relaunchRequired;
  // Launches of one profile share its name; the start time tells them apart.
  const started = formatDateTime(item.createdAt);
  const which = `${item.name}, started ${started}`;
  // Without a launcher, launching again could only fail: offer the command instead.
  const needsBootstrap = Boolean(
    onBootstrap && (launcher === false || (item.error && launchErrorParts(item.error).launcherUnreachable)),
  );
  return (
    <li className="border-b px-4 py-3 last:border-b-0 sm:px-5">
      <div className="flex flex-col gap-2.5 md:flex-row md:items-start md:justify-between md:gap-6">
        <div className="min-w-0 flex-1 space-y-0.5">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
            <Status meta={launchStatusMeta(item.status)} />
            <p className="min-w-0 truncate text-sm font-semibold">{item.name}</p>
            {relaunchRequired ? <Badge variant="warning">Relaunch required</Badge> : null}
            {item.archivedAt ? <Badge variant="secondary">Archived</Badge> : null}
          </div>
          <p className="text-[13px] text-muted-foreground">
            {targetLabel(item.target)} ·{" "}
            {item.workerId ? (
              <>
                worker <span className="break-all font-mono text-xs">{item.workerId}</span>
              </>
            ) : active ? (
              "no worker connected yet"
            ) : (
              "no worker connected"
            )}{" "}
            · <span title={`Updated ${relativeTime(item.updatedAt)}`}>started {started}</span>
          </p>
          {/* The image recorded at launch time, which may differ from the profile's current one. */}
          <ImageRef image={item.image} prefix="Launched with" />
          {item.error ? <LaunchError error={item.error} /> : null}
        </div>
        <div className="grid grid-cols-2 gap-2 md:flex md:shrink-0 md:items-center">
          {!canManage ? null : active ? (
            <Button size="sm" variant="outline" loading={stopping} onClick={onStop} aria-label={`Stop ${which}`}>
              <Square /> Stop
            </Button>
          ) : needsBootstrap ? (
            <Button size="sm" variant="outline" onClick={onBootstrap} aria-label={`Start ${item.name} by hand`}>
              <Boxes /> Start by hand
            </Button>
          ) : (
            <Button
              size="sm"
              variant="outline"
              loading={relaunching}
              onClick={onRelaunch}
              aria-label={`Launch ${item.name} again`}
            >
              <Rocket /> Launch again
            </Button>
          )}
          <Button size="sm" variant="ghost" onClick={onLogs} aria-label={`Logs for ${which}`}>
            <ScrollText /> Logs
          </Button>
          {end.archive ? (
            <Button size="sm" variant="ghost" disabled={ending} onClick={onArchive} aria-label={`Archive ${which}`}>
              <Archive /> Archive
            </Button>
          ) : null}
          {canRestore ? (
            <Button size="sm" variant="ghost" disabled={ending} onClick={onRestore} aria-label={`Restore ${which} to History`}>
              <ArchiveRestore /> Restore
            </Button>
          ) : null}
          {end.remove ? (
            <Button
              size="sm"
              variant="ghost"
              className="text-destructive hover:text-destructive"
              disabled={ending}
              onClick={onDelete}
              aria-label={`Delete ${which}`}
            >
              <Trash2 /> Delete
            </Button>
          ) : null}
        </div>
      </div>
    </li>
  );
}

/**
 * Launches that have ended, plus any still running whose profile is not on this page.
 * A profile's running launches are shown on its own row.
 */
export function LaunchesSection({
  launches,
  shownOnProfiles,
  view,
  onViewChange,
  permissions,
  isRelaunching,
  isStopping,
  isEnding,
  archivingEnded,
  onLogs,
  onStop,
  onRelaunch,
  onBootstrap,
  launcher,
  onArchive,
  onArchiveEnded,
  onRestore,
  onDelete,
}: {
  /** Every launch, ended and archived ones included; the view picks what is shown. */
  launches: ReturnType<typeof useWorkerLaunches>;
  /** Running launches a profile row already shows, left out of History. */
  shownOnProfiles: ReadonlySet<string>;
  view: LaunchView;
  onViewChange: (value: LaunchView) => void;
  permissions: readonly string[] | undefined;
  isRelaunching: (item: WorkerLaunch) => boolean;
  isStopping: (item: WorkerLaunch) => boolean;
  isEnding: (item: WorkerLaunch) => boolean;
  archivingEnded: boolean;
  onLogs: (item: WorkerLaunch) => void;
  onStop: (item: WorkerLaunch) => void;
  onRelaunch: (item: WorkerLaunch) => void;
  /** Open the by-hand bootstrap for the launch's profile; absent when the profile is gone. */
  onBootstrap: (item: WorkerLaunch) => (() => void) | undefined;
  /** Whether ORBIT can start workers itself. Undefined while that is not known yet. */
  launcher?: boolean;
  onArchive: (item: WorkerLaunch) => void;
  onArchiveEnded: (items: WorkerLaunch[]) => void;
  onRestore: (item: WorkerLaunch) => void;
  onDelete: (item: WorkerLaunch) => void;
}) {
  const all = launches.data ?? [];
  const history = all.filter((item) => !item.archivedAt && !shownOnProfiles.has(item.id));
  const archived = all.filter((item) => item.archivedAt);
  const launchList = view === "archived" ? archived : history;
  const archivable = history.filter((item) => launchEndActions(item, permissions).archive);
  return (
    <Section
      title="Launch history"
      description="Launches that have ended. A setup's running launches are on its row above."
      actions={
        <>
          {view !== "archived" && archivable.length > 1 ? (
            <Button
              size="sm"
              variant="outline"
              loading={archivingEnded}
              onClick={() => onArchiveEnded(archivable)}
            >
              <Archive /> Archive all {archivable.length} ended
            </Button>
          ) : null}
          <Segmented
            label="Launches to show"
            value={view === "archived" ? "archived" : "history"}
            onChange={(value) => onViewChange(value as LaunchView)}
            options={[
              { value: "history", label: "History", count: launches.data ? history.length : undefined },
              { value: "archived", label: "Archived", count: launches.data ? archived.length : undefined },
            ]}
          />
        </>
      }
    >
      {launches.isLoading ? (
        <Card className="overflow-hidden">
          <div className="px-5 py-4">
            <Skeleton className="h-12" />
          </div>
        </Card>
      ) : launches.isError ? (
        <Callout
          tone="danger"
          title="Launches could not be loaded"
          action={
            <Button size="sm" variant="outline" onClick={() => void launches.refetch()}>
              Try again
            </Button>
          }
        >
          {errorMessage(launches.error)}
        </Callout>
      ) : !launchList.length ? (
        <EmptyState
          icon={<Rocket />}
          title={view === "archived" ? "No archived launches" : "No ended launches"}
          description={
            view === "archived"
              ? "Archive an ended launch in History to move it here."
              : "A launch appears here once its worker stops or fails to start."
          }
        />
      ) : (
        <Card className="overflow-hidden">
          <ul>
            {launchList.map((item) => (
              <LaunchRow
                key={item.id}
                item={item}
                permissions={permissions}
                relaunching={isRelaunching(item)}
                stopping={isStopping(item)}
                ending={isEnding(item)}
                onLogs={() => onLogs(item)}
                onStop={() => onStop(item)}
                onRelaunch={() => onRelaunch(item)}
                onBootstrap={onBootstrap(item)}
                launcher={launcher}
                onArchive={() => onArchive(item)}
                onRestore={() => onRestore(item)}
                onDelete={() => onDelete(item)}
              />
            ))}
          </ul>
        </Card>
      )}
    </Section>
  );
}
