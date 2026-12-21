import { toast } from "sonner";
import { errorMessage } from "@orbit/api-client";

import { api } from "@/lib/api";
import { unwrap } from "@/lib/http";
import { brandName } from "@/lib/presentation";
import type { WorkerProfile } from "@/lib/types";

type ProfileLike = {
  id: string;
  harnessKind: string;
  enabled: boolean;
  agentScope?: string | null;
  agentIds: string[];
};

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
 * worker setups. It reuses an enabled worker setup that covers the agent, or creates one,
 * then asks the launcher to start it. A failure leaves the run queued and says so.
 */
export async function startWorkerFor(options: {
  harness: string;
  agentId: string;
  /** Where a newly created worker setup runs. */
  target: "local" | "docker" | "kubernetes";
  profiles: readonly ProfileLike[];
}): Promise<void> {
  const { harness, agentId, target, profiles } = options;
  // Reuse an enabled profile for this harness that covers this agent; a disabled
  // or out-of-scope profile would accept the work and then never run it.
  let profileId = profiles.find(
    (p) =>
      p.harnessKind === harness &&
      p.enabled &&
      (p.agentScope !== "selected" || p.agentIds.includes(agentId)),
  )?.id;
  if (!profileId) {
    try {
      const created = await createWorkerSetup({
        name: `Auto: ${harness}`,
        harness,
        target,
        agentIds: [agentId],
      });
      profileId = created.id;
      toast.success("Worker setup created");
    } catch (error) {
      toast.error(errorMessage(error));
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
      toast.warning(
        `No ${brandName(harness)} worker is online and ORBIT could not start one. The work is queued until a worker connects.`,
      );
    }
  }
}

/** What someone who cannot start a worker reads after queueing a run nobody can take yet. */
export function queuedWithoutWorkerMessage(harness: string, ask: string): string {
  return `No ${brandName(harness)} worker is online. The work is queued until one connects. Ask ${ask} to launch a worker.`;
}
