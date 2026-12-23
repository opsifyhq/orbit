import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { freeSetupName } from "@/lib/add-worker";
import { api } from "@/lib/api";
import { unwrap } from "@/lib/http";
import { brandName } from "@/lib/presentation";
import type { WorkerProfile } from "@/lib/types";
import { aWorker, reusableWorkerSetup, workerTargetFor, type WorkerSetupLike } from "@/lib/worker-readiness";

/**
 * Create a worker setup with everything but its harness and target defaulted, and enable
 * it. Start work and "Add a worker" on the Workers page share it. Throws what the API
 * answered, so the caller says what went wrong where the person is looking.
 */
export async function createWorkerSetup(options: {
  name: string;
  harness: string;
  target: "local" | "docker" | "kubernetes";
  /** Limit the setup to these agents; empty means every agent. */
  agentIds?: string[];
  /** Variable sets to attach, for a harness that signs in from a worker variable. */
  envMappingIds?: string[];
}): Promise<WorkerProfile> {
  const created = unwrap(
    await api.POST("/api/v1/worker-profiles", {
      body: {
        name: options.name,
        harnessKind: options.harness,
        target: options.target,
        executionDriver: "process",
        // Empty image/tag: the API applies ORBIT_IMAGE_PREFIX/TAG, and an empty
        // tag makes the worker follow the installed platform version.
        image: "",
        imageTag: "",
        agentIds: options.agentIds ?? [],
        envMappingIds: options.envMappingIds ?? [],
        env: {},
        resources: {},
      },
    }),
  );
  return unwrap(
    await api.POST("/api/v1/worker-profiles/{profile_id}/enable", {
      params: { path: { profile_id: created.id } },
    }),
  );
}

/**
 * Start a worker for a run that was just queued with no worker online for its harness.
 * Start work and the Run dialog share it, and call it only for a role that may change
 * worker setups. It reuses an enabled worker setup that covers the agent and runs where
 * the run is placed, or creates one there, and for a run placed anywhere it stays where the
 * launcher starts workers. Then it asks the launcher to start it. A failure
 * leaves the run queued and says so. An installation without a launcher cannot start one:
 * nothing is created there, and the run's page says how to start a worker.
 */
export async function startWorkerFor(options: {
  harness: string;
  agentId: string;
  /** Where the run is placed: "local", "docker", "kubernetes", or anywhere when empty or "auto". */
  placement?: string | null;
  profiles: readonly (WorkerSetupLike & { name: string })[];
  launcher: boolean | undefined;
  /** `launcherTarget` from meta: where the launcher starts workers, when the installation says. */
  launcherTarget?: string | null;
}): Promise<void> {
  if (options.launcher === false) return;
  const { harness, agentId, placement, profiles, launcherTarget } = options;
  let profileId = reusableWorkerSetup(profiles, { harness, agentId, placement, launcherTarget })?.id;
  if (!profileId) {
    try {
      const created = await createWorkerSetup({
        // One for another agent or another place may have the plain name already.
        name: freeSetupName(
          `Auto: ${harness}`,
          profiles.map((profile) => profile.name),
        ),
        harness,
        target: workerTargetFor(placement, launcherTarget),
        agentIds: [agentId],
      });
      profileId = created.id;
    } catch (error) {
      toast.warning(`ORBIT could not set up ${aWorker(brandName(harness))}. The run waits. ${errorMessage(error)}`);
    }
  }

  if (profileId) {
    try {
      unwrap(
        await api.POST("/api/v1/worker-profiles/{profile_id}/launch", {
          params: { path: { profile_id: profileId } },
        }),
      );
    } catch {
      toast.warning(`ORBIT could not start ${aWorker(brandName(harness))}. The run waits until one connects.`);
    }
  }
}
