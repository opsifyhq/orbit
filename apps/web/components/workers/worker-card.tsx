"use client";

import {
  Boxes,
  Copy,
  Download,
  Ellipsis,
  Pencil,
  Power,
  PowerOff,
  Rocket,
  RotateCw,
  ScrollText,
  Square,
  Terminal,
  Trash2,
} from "lucide-react";
import { toast } from "sonner";

import { useCan } from "@/components/role-gate";
import { exportResource } from "@/components/export-resource-button";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { ResourceAccess } from "@/components/ui/resource-access";
import { Status, type StatusMeta } from "@/components/ui/status";
import { copyText } from "@/lib/browser";
import { brandName } from "@/lib/presentation";
import type { WorkerLaunch, WorkerProfile } from "@/lib/types";
import { relativeTime } from "@/lib/utils";
import { pinnedTagState } from "@/lib/worker-launches";

import type { SectionId } from "./editor-sections";
import { ImageRef, launchStatusMeta, targetLabel } from "./shared";

/** Whether the profile is running, idle or switched off. Always a glyph plus a word. */
function runState(runningCount: number, connectedCount: number, enabled: boolean, loading: boolean): StatusMeta {
  // Until launches and workers load, "Not running" would be a guess that later flips.
  if (loading) return { label: "Checking", tone: "neutral", shape: "dashed" };
  if (runningCount) return { label: `${runningCount} running`, tone: "success", shape: "orbiting" };
  // A worker started by hand has no launch, but it is this profile at work all the same.
  if (connectedCount) return { label: `${connectedCount} connected`, tone: "success", shape: "solid" };
  if (!enabled) return { label: "Disabled", tone: "neutral", shape: "slash" };
  return { label: "Not running", tone: "neutral", shape: "dashed" };
}

/** A worker this profile has running: a launch, the live worker behind it, or both. */
export type ProfileActivity = {
  key: string;
  /** The launcher's record, absent for a worker started by hand. */
  launch?: WorkerLaunch;
  /** The worker's heartbeat, absent until it connects. */
  worker?: { workerId: string; live: boolean; lastHeartbeatAt: string };
  /** A launch started this worker and has ended, while the worker still reports. */
  launchEnded?: boolean;
};

function activityState(item: ProfileActivity): StatusMeta {
  if (item.worker && !item.worker.live) return { label: "Stale", tone: "warning", shape: "alert" };
  if (item.worker) return { label: "Live", tone: "success", shape: "solid" };
  return launchStatusMeta(item.launch?.status ?? "pending");
}

/** One worker profile in the Profiles list: state, what it runs, and the next action. */
export function WorkerCard({
  profile,
  checkbox,
  runningCount,
  connectedCount,
  activity,
  activityLoading = false,
  lastLaunch,
  platformVersion,
  launcher,
  launching,
  launchDisabled,
  relaunching,
  onLaunch,
  onRelaunch,
  onBootstrap,
  onLogs,
  onStopLaunch,
  stoppingLaunch,
  onEdit,
  onToggle,
  onDelete,
}: {
  profile: WorkerProfile;
  checkbox?: React.ReactNode;
  runningCount: number;
  /** Live workers on this profile that no launch accounts for (started by hand). */
  connectedCount: number;
  /** What is running from this profile right now, shown on the row itself. */
  activity: ProfileActivity[];
  /** Launches or live workers are still loading. */
  activityLoading?: boolean;
  onStopLaunch: (launch: WorkerLaunch) => void;
  stoppingLaunch: (launch: WorkerLaunch) => boolean;
  /** The profile's newest launch, to say how the last attempt ended. */
  lastLaunch: WorkerLaunch | undefined;
  platformVersion: string | undefined;
  /** Whether ORBIT can start workers itself. Undefined while that is not known yet. */
  launcher?: boolean;
  launching: boolean;
  launchDisabled: boolean;
  relaunching: boolean;
  onLaunch: () => void;
  onRelaunch: () => void;
  onBootstrap: () => void;
  onLogs: (launch: WorkerLaunch) => void;
  onEdit: (section?: SectionId) => void;
  onToggle: () => void;
  onDelete: () => void;
}) {
  // Launching, editing, bootstrapping, enabling and deleting a worker setup, and stopping
  // its workers, need a role that can change settings. Others read the row.
  const canManage = useCan("settings:write", profile.canManage).allowed;
  const scoped = (profile as WorkerProfile & { agentScope?: string }).agentScope === "selected";
  const tagState = pinnedTagState(profile.imageTag, platformVersion);
  const shownTag = profile.imageTag || platformVersion || "platform tag";
  const lastFailed = !runningCount && lastLaunch?.status === "failed" ? lastLaunch : undefined;

  return (
    <li className="border-b px-4 py-3.5 last:border-b-0 sm:px-5">
      <div className="flex flex-col gap-3 md:flex-row md:items-start md:justify-between md:gap-6">
        <div className="min-w-0 flex-1 space-y-1">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
            {checkbox}
            <h3 className="min-w-0 break-words text-sm font-semibold">{profile.name}</h3>
            <Status meta={runState(runningCount, connectedCount, profile.enabled, activityLoading)} />
            {(runningCount || connectedCount) && !profile.enabled ? <Badge variant="outline">Disabled</Badge> : null}
          </div>
          {lastFailed ? (
            <p className="flex flex-wrap items-center gap-x-2 text-[13px] text-destructive">
              <span>Last launch failed {relativeTime(lastFailed.updatedAt)}.</span>
              <button
                type="button"
                onClick={() => onLogs(lastFailed)}
                className="inline-flex min-h-8 items-center rounded-md font-medium text-foreground underline decoration-border-strong underline-offset-2 hover:decoration-foreground"
                aria-label={`Logs for the failed launch of ${profile.name}`}
              >
                Logs
              </button>
            </p>
          ) : null}
          <p className="text-[13px] text-muted-foreground">
            {brandName(profile.harnessKind)} · {targetLabel(profile.target)}
            {profile.replicas > 1 ? ` · ${profile.replicas} replicas` : ""} ·{" "}
            {profile.executionDriver === "docker" ? "container per execution" : "long-lived process"}
            <span className="hidden sm:inline"> · Updated {relativeTime(profile.updatedAt)}</span>
          </p>
          <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
            <ImageRef image={profile.image} tag={shownTag} />
            {tagState === "older" && !canManage ? (
              <Badge variant="warning" title={`Pinned to ${profile.imageTag}; the platform is ${platformVersion}.`}>
                Update available
              </Badge>
            ) : tagState === "older" ? (
              <button
                type="button"
                onClick={() => onEdit("runtime")}
                aria-label={`Update available for ${profile.name}: pinned to ${profile.imageTag}, platform is ${platformVersion}. Open runtime settings.`}
                title={`Pinned to ${profile.imageTag}; the platform is ${platformVersion}. Edit to follow the platform.`}
                className="inline-flex min-h-8 items-center rounded-md"
              >
                <Badge variant="warning">Update available</Badge>
              </button>
            ) : tagState === "follows" ? (
              <Badge variant="secondary" title="Relaunched automatically after a platform upgrade">
                Follows platform
              </Badge>
            ) : (
              <Badge
                variant="outline"
                title={
                  tagState === "current" || !platformVersion
                    ? undefined
                    : `The platform is on ${platformVersion}. This setup stays on ${profile.imageTag} until you change it.`
                }
              >
                Pinned
              </Badge>
            )}
          </div>
          <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
            <Badge variant="secondary">
              {scoped ? `${profile.agentIds.length} ${profile.agentIds.length === 1 ? "agent" : "agents"}` : "All agents"}
            </Badge>
            <ResourceAccess inline ownerTeamId={profile.ownerTeamId} visibility={profile.visibility} />
          </div>
        </div>

        <div className="flex flex-col gap-1.5 md:shrink-0 md:items-end">
        <div className="flex items-center gap-2">
          {!canManage ? null : runningCount ? (
            <Button
              size="sm"
              variant="outline"
              className="max-md:flex-1"
              loading={relaunching}
              onClick={onRelaunch}
            >
              <RotateCw /> Relaunch
            </Button>
          ) : launcher === false ? (
            // No launcher: Launch could only fail, so the row offers the command instead.
            <Button
              size="sm"
              variant="outline"
              className="max-md:flex-1"
              disabled={!profile.enabled}
              onClick={onBootstrap}
            >
              <Terminal /> Show command
            </Button>
          ) : (
            // Outline: the page's one solid action is Add a worker.
            <Button
              size="sm"
              variant="outline"
              className="max-md:flex-1"
              loading={launching}
              disabled={launchDisabled || !profile.enabled}
              onClick={onLaunch}
            >
              <Rocket /> {lastFailed ? "Launch again" : "Launch"}
            </Button>
          )}
          {canManage ? (
            <Button size="sm" variant="outline" className="max-md:flex-1" onClick={() => onEdit()}>
              <Pencil /> Edit
            </Button>
          ) : null}
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button size="icon" variant="ghost" aria-label={`More actions for ${profile.name}`}>
                <Ellipsis />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              {canManage && launcher !== false ? (
                <DropdownMenuItem onSelect={onBootstrap}>
                  <Boxes /> Start by hand
                </DropdownMenuItem>
              ) : null}
              <DropdownMenuItem
                onSelect={async () => {
                  if (await copyText(profile.id)) toast.success("Setup ID copied");
                  else toast.error("Copying is not available in this browser");
                }}
              >
                <Copy /> Copy setup ID
              </DropdownMenuItem>
              <DropdownMenuItem onSelect={() => void exportResource("worker_profiles", profile.id, profile.name)}>
                <Download /> Export as YAML
              </DropdownMenuItem>
              {canManage ? (
                <>
                  <DropdownMenuItem onSelect={onToggle}>
                    {profile.enabled ? (
                      <>
                        <PowerOff /> Disable setup
                      </>
                    ) : (
                      <>
                        <Power /> Enable setup
                      </>
                    )}
                  </DropdownMenuItem>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem destructive disabled={profile.enabled} onSelect={onDelete}>
                    <Trash2 />
                    {profile.enabled ? "Delete setup (disable first)" : "Delete setup"}
                  </DropdownMenuItem>
                </>
              ) : null}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
          {/* Why Launch or Show command is off, in words; a tooltip is not seen on a phone. */}
          {canManage && !runningCount && !profile.enabled ? (
            <p className="text-[13px] text-muted-foreground md:max-w-56 md:text-right">
              This setup is disabled. Enable it from the menu next to Edit to{" "}
              {launcher === false ? "start a worker from it" : "launch it"}.
            </p>
          ) : null}
        </div>
      </div>
      {activity.length ? (
        <ul className="mt-3 border-t" aria-label={`Workers running from ${profile.name}`}>
          {activity.map((item) => {
            const workerId = item.worker?.workerId ?? item.launch?.workerId;
            return (
              <li
                key={item.key}
                className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b py-2 last:border-b-0 last:pb-0"
              >
                <Status meta={activityState(item)} />
                <p className="min-w-0 flex-1 basis-48 text-[13px] text-muted-foreground">
                  {workerId ? (
                    <span className="break-all font-mono text-foreground">{workerId}</span>
                  ) : (
                    "Waiting for the worker to connect"
                  )}
                  {item.worker ? ` · heartbeat ${relativeTime(item.worker.lastHeartbeatAt)}` : ""}
                  {item.launch ? "" : item.launchEnded ? " · its launch has ended" : " · started by hand"}
                </p>
                {item.launch ? (
                  <div className="flex items-center gap-1">
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => onLogs(item.launch!)}
                      aria-label={`Logs for ${workerId ?? `the launch of ${profile.name}`}`}
                    >
                      <ScrollText /> Logs
                    </Button>
                    {canManage ? (
                      <Button
                        size="sm"
                        variant="ghost"
                        loading={stoppingLaunch(item.launch)}
                        onClick={() => onStopLaunch(item.launch!)}
                        aria-label={`Stop ${workerId ?? `the launch of ${profile.name}`}`}
                      >
                        <Square /> Stop
                      </Button>
                    ) : null}
                  </div>
                ) : null}
              </li>
            );
          })}
        </ul>
      ) : null}
    </li>
  );
}
