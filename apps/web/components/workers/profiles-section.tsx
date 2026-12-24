import { Plus, Server } from "lucide-react";
import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";

import { useCan } from "@/components/role-gate";
import { BulkAccessDialog } from "@/components/bulk-access-dialog";
import { Button } from "@/components/ui/button";
import { Callout } from "@/components/ui/callout";
import { Checkbox } from "@/components/ui/checkbox";
import { Select } from "@/components/ui/select";
import { SelectAllButton, SelectionBar, toggleShown } from "@/components/ui/resource-list";
import { Card } from "@/components/ui/card";
import { EmptyState } from "@/components/ui/empty-state";
import { Section } from "@/components/ui/section";
import { Skeleton } from "@/components/ui/skeleton";
import { listAccessTeams } from "@/lib/access-teams";
import type { useWorkerProfiles } from "@/lib/queries";
import type { WorkerLaunch, WorkerProfile } from "@/lib/types";
import { lastLaunchByProfile } from "@/lib/worker-launches";
import { launchAccountsWorker, workersWithoutLaunch } from "@/lib/worker-state";
import { errorMessage } from "@orbit/api-client";

import type { SectionId } from "./editor-sections";
import { isActive } from "./shared";
import { WorkerCard, type ProfileActivity } from "./worker-card";

/** Each profile is one worker definition. Launch starts a worker from it. */
export function ProfilesSection({
  profiles,
  launches,
  liveWorkers,
  activityLoading,
  platformVersion,
  launcher,
  launchPendingFor,
  launchPending,
  relaunchPendingFor,
  onCreate,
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
  profiles: ReturnType<typeof useWorkerProfiles>;
  launches: WorkerLaunch[];
  /** Live workers by profile id, to count the ones no launch accounts for. */
  liveWorkers: Array<{
    live: boolean;
    profileId?: string | null;
    workerId: string;
    tokenId?: string | null;
    lastHeartbeatAt: string;
    tokenRevokedAt?: string | null;
  }>;
  /** Launches or live workers have not loaded yet, so whether a profile runs is unknown. */
  activityLoading: boolean;
  platformVersion: string | undefined;
  /** Whether ORBIT can start workers itself. Undefined while that is not known yet. */
  launcher: boolean | undefined;
  launchPendingFor: (profile: WorkerProfile) => boolean;
  launchPending: boolean;
  relaunchPendingFor: (profile: WorkerProfile) => boolean;
  onCreate: () => void;
  onLaunch: (profile: WorkerProfile) => void;
  onRelaunch: (profile: WorkerProfile) => void;
  onBootstrap: (profile: WorkerProfile) => void;
  onLogs: (launch: WorkerLaunch) => void;
  onStopLaunch: (launch: WorkerLaunch) => void;
  stoppingLaunch: (launch: WorkerLaunch) => boolean;
  onEdit: (profile: WorkerProfile, section?: SectionId) => void;
  onToggle: (profile: WorkerProfile) => void;
  onDelete: (profile: WorkerProfile) => void;
}) {
  // Selecting setups leads only to changing their access, an installation setting.
  const canManage = useCan("settings:write");
  const [teamFilter, setTeamFilter] = useState("all");
  const [visibilityFilter, setVisibilityFilter] = useState("all");
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [bulkOpen, setBulkOpen] = useState(false);
  const accessTeams = useQuery({ queryKey: ["access-teams"], queryFn: listAccessTeams, staleTime: 60_000 });
  const visible = useMemo(
    () =>
      (profiles.data ?? []).filter((profile) => {
        if (teamFilter === "none" && profile.ownerTeamId) return false;
        if (teamFilter !== "all" && teamFilter !== "none" && profile.ownerTeamId !== teamFilter) return false;
        if (visibilityFilter !== "all" && profile.visibility !== visibilityFilter) return false;
        return true;
      }),
    [profiles.data, teamFilter, visibilityFilter],
  );
  const activityFor = (profile: WorkerProfile): ProfileActivity[] => {
    const active = launches.filter((item) => item.profileId === profile.id && isActive(item));
    const launched: ProfileActivity[] = active.flatMap((launch) => {
      const matched = liveWorkers.filter((worker) => launchAccountsWorker(launch, worker));
      if (matched.length === 0) return [{ key: launch.id, launch, worker: undefined }];
      return matched.map((worker): ProfileActivity => ({ key: `${launch.id}:${worker.workerId}`, launch, worker }));
    });
    const others = workersWithoutLaunch(
      liveWorkers.filter((worker) => worker.profileId === profile.id),
      active,
      launches,
    ).map(({ worker, ended }) => ({ key: worker.workerId, worker, launchEnded: ended }));
    return [...launched, ...others];
  };
  const lastLaunches = useMemo(() => lastLaunchByProfile(launches), [launches]);
  const filtered = teamFilter !== "all" || visibilityFilter !== "all";
  // Filters and bulk selection earn their row once there is something to narrow down.
  const showTools = (profiles.data?.length ?? 0) > 1 || filtered;
  const selectedIds = visible.filter((profile) => selected.has(profile.id)).map((profile) => profile.id);
  return (
    <Section
      title="Setups"
      count={profiles.data?.length}
      description={
        launcher === false
          ? "Each worker setup is one worker definition. Show command gives you the command that starts a worker from it."
          : "Each worker setup is one worker definition. Launch starts a worker from it."
      }
    >
      {profiles.isLoading ? (
        <Card className="overflow-hidden">
          {Array.from({ length: 2 }).map((_, index) => (
            <div key={index} className="border-b px-5 py-4 last:border-b-0">
              <Skeleton className="h-14" />
            </div>
          ))}
        </Card>
      ) : profiles.isError ? (
        <Callout
          tone="danger"
          title="Setups could not be loaded"
          action={
            <Button size="sm" variant="outline" onClick={() => void profiles.refetch()}>
              Try again
            </Button>
          }
        >
          {errorMessage(profiles.error)}
        </Callout>
      ) : !profiles.data?.length ? (
        <EmptyState
          icon={<Server />}
          title="No worker setups yet"
          description={
            canManage.allowed || canManage.loading
              ? "A worker setup says what a worker runs: its harness, where it starts, and which agents it may claim. Add a worker to get one with the usual settings."
              : "A worker setup says what a worker runs: its harness, where it starts, and which agents it may claim."
          }
          action={
            canManage.allowed ? (
              <Button variant="outline" onClick={onCreate}>
                <Plus /> Add a worker
              </Button>
            ) : canManage.loading ? undefined : (
              <p className="text-[13px] text-muted-foreground">{canManage.reason("add workers")}</p>
            )
          }
        />
      ) : (
        <>
          {showTools ? (
          <div className="mb-3 flex flex-wrap items-center gap-2">
            <Select aria-label="Access team" value={teamFilter} onChange={(event) => setTeamFilter(event.target.value)} className="w-auto min-w-40">
              <option value="all">All access teams</option>
              <option value="none">No access team</option>
              {(accessTeams.data ?? []).map((team) => <option key={team.id} value={team.id}>{team.name}</option>)}
            </Select>
            <Select aria-label="Filter setups by visibility" value={visibilityFilter} onChange={(event) => setVisibilityFilter(event.target.value)} className="w-auto min-w-40">
              <option value="all">All access</option>
              <option value="private">Private</option>
              <option value="team">Team</option>
              <option value="org">Organization</option>
            </Select>
            {canManage.allowed ? (
              <SelectAllButton count={visible.length} selected={selectedIds.length} onSelectAll={() => setSelected(new Set(visible.map((profile) => profile.id)))} />
            ) : null}
            {filtered ? (
              <p className="tabular text-[13px] text-muted-foreground" aria-live="polite">
                {visible.length} of {profiles.data.length} shown
              </p>
            ) : null}
          </div>
          ) : null}
          <SelectionBar
            count={selectedIds.length}
            noun="worker setups"
            allShownSelected={visible.length > 0 && selectedIds.length === visible.length}
            onSelectAllShown={(checked) => setSelected((current) => toggleShown(current, visible.map((profile) => profile.id), checked))}
            onClear={() => setSelected(new Set())}
          >
            <Button size="sm" variant="outline" onClick={() => setBulkOpen(true)}>Change access</Button>
          </SelectionBar>
          <BulkAccessDialog
            open={bulkOpen}
            onOpenChange={setBulkOpen}
            resource="worker_profiles"
            ids={selectedIds}
            onDone={() => setSelected(new Set())}
          />
          {visible.length === 0 ? (
            <EmptyState
              title="No setups match these filters"
              description="Change the team or access filter to see the others."
              action={
                <Button
                  variant="outline"
                  onClick={() => {
                    setTeamFilter("all");
                    setVisibilityFilter("all");
                  }}
                >
                  Clear filters
                </Button>
              }
            />
          ) : (
          <Card className="overflow-hidden">
          <ul>
            {visible.map((profile) => (
              <WorkerCard
                key={profile.id}
                profile={profile}
                checkbox={
                  showTools && canManage.allowed ? (
                    // The label pads the 16px box out to a 32px target.
                    <label className="relative z-10 -m-2 inline-flex cursor-pointer p-2">
                      <Checkbox
                        aria-label={`Select ${profile.name}`}
                        checked={selected.has(profile.id)}
                        onChange={(event) => setSelected((current) => toggleShown(current, [profile.id], event.target.checked))}
                      />
                    </label>
                  ) : undefined
                }
                activity={activityFor(profile)}
                connectedCount={activityFor(profile).filter((item) => !item.launch && item.worker?.live).length}
                onStopLaunch={onStopLaunch}
                stoppingLaunch={stoppingLaunch}
                lastLaunch={lastLaunches.get(profile.id)}
                onLogs={onLogs}
                runningCount={
                  launches.filter((item) => item.profileId === profile.id && isActive(item)).length
                }
                activityLoading={activityLoading}
                platformVersion={platformVersion}
                launcher={launcher}
                launching={launchPendingFor(profile)}
                launchDisabled={launchPending}
                relaunching={relaunchPendingFor(profile)}
                onLaunch={() => onLaunch(profile)}
                onRelaunch={() => onRelaunch(profile)}
                onBootstrap={() => onBootstrap(profile)}
                onEdit={(section) => onEdit(profile, section)}
                onToggle={() => onToggle(profile)}
                onDelete={() => onDelete(profile)}
              />
            ))}
          </ul>
          </Card>
          )}
        </>
      )}
    </Section>
  );
}
