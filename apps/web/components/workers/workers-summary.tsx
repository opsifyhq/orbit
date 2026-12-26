import type { ReactNode } from "react";

import { Status } from "@/components/ui/status";
import type { WorkerLaunch, WorkerProfile } from "@/lib/types";
import { workerState } from "@/lib/worker-state";

/** The at-a-glance facts shown under the page title. */
export function workersSummary({
  workers,
  profiles,
  failedLaunches,
}: {
  workers:
    | Array<{ live: boolean; tokenRevokedAt?: string | null; tokenExpiresAt?: string | null }>
    | undefined;
  profiles: WorkerProfile[] | undefined;
  failedLaunches: WorkerLaunch[];
}): ReactNode[] {
  const summary: ReactNode[] = [];
  if (workers) {
    const liveCount = workers.filter((worker) => worker.live).length;
    const staleCount = workers.filter((worker) => workerState(worker) === "stale").length;
    summary.push(
      <Status
        key="live"
        meta={
          liveCount
            ? { label: `${liveCount} live ${liveCount === 1 ? "worker" : "workers"}`, tone: "success", shape: "solid" }
            : { label: "No live workers", tone: "neutral", shape: "dashed" }
        }
      />,
    );
    if (staleCount) {
      summary.push(
        <Status key="stale" meta={{ label: `${staleCount} stale`, tone: "warning", shape: "alert" }} />,
      );
    }
  }
  if (failedLaunches.length) {
    summary.push(
      <Status
        key="failed"
        meta={{
          label: `${failedLaunches.length} failed ${failedLaunches.length === 1 ? "launch" : "launches"}`,
          tone: "danger",
          shape: "cross",
        }}
      />,
    );
  }
  // "0 of 0 setups enabled" next to a live worker reads as a fault; a worker can run without a setup.
  if (profiles?.length) {
    const enabledCount = profiles.filter((profile) => profile.enabled).length;
    summary.push(
      <span key="enabled" className="tabular text-[13px] text-muted-foreground">
        {enabledCount} of {profiles.length} setups enabled
      </span>,
    );
  }
  return summary;
}

/** A launch that got a worker up: running now, or stopped after it had started. */
function launchedWell(launch: WorkerLaunch): boolean {
  return launch.status === "running" || (launch.status === "stopped" && Boolean(launch.startedAt));
}

/**
 * Failures still worth an alarm: a failure is settled once the same profile has launched
 * successfully after it, so a relaunch that worked clears the callout.
 */
export function unresolvedFailures(failed: WorkerLaunch[], launches: WorkerLaunch[]): WorkerLaunch[] {
  const latestSuccess = new Map<string, number>();
  for (const launch of launches) {
    if (!launchedWell(launch)) continue;
    const at = new Date(launch.createdAt).getTime();
    if (at > (latestSuccess.get(launch.profileId) ?? -Infinity)) latestSuccess.set(launch.profileId, at);
  }
  return failed.filter(
    (launch) => new Date(launch.createdAt).getTime() > (latestSuccess.get(launch.profileId) ?? -Infinity),
  );
}
