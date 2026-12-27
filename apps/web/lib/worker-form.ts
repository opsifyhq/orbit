/**
 * The worker setup form's values: from a stored profile, to a request body, and which edits a
 * running worker only picks up after a relaunch. Kept free of React so `node --test` can load it.
 */
import type { WorkerProfile } from "./types.ts";
import { toolRulesBody, toolRulesFrom, type ToolRule } from "./worker-profile-validation.ts";

export type InlineMapping = {
  envVar: string;
  /** A variable has one source: a connection's credential or a stored secret. */
  source: "connection" | "secret";
  connectionId: string;
  secretKey: string;
  /** Carried through untouched so a save never drops a field the form does not show. */
  secretRef?: string | null;
};

export type WorkerFormValues = {
  name: string;
  harness: string;
  target: string;
  driver: string;
  image: string;
  tag: string;
  authSecret: string;
  envMappings: InlineMapping[];
  envMappingIds: string[];
  agentScope: "all" | "selected";
  agentIds: string[];
  cpuRequest: string;
  memoryRequest: string;
  cpuLimit: string;
  memoryLimit: string;
  workspaceSize: string;
  replicas: string;
  allowWebSearch: boolean;
  allowWebFetch: boolean;
  allowGlab: boolean;
  allowGh: boolean;
  toolRules: ToolRule[];
  /** Catalog tool slugs the launcher adds to the worker (ADR 0018). */
  tools: string[];
};

type Resources = {
  requests?: { cpu?: string; memory?: string };
  limits?: { cpu?: string; memory?: string };
  workspace?: { sizeLimit?: string };
};

/**
 * Harness-neutral starting point. Image and tag stay empty so the API applies the
 * installation's registry and version. The model is chosen on the agent/team, not on the
 * worker profile.
 */
export const DEFAULT_WORKER_FORM: WorkerFormValues = {
  // Named after the harness once one is chosen (see `workerSetupName`).
  name: "",
  harness: "",
  target: "docker",
  driver: "process",
  image: "",
  tag: "",
  authSecret: "",
  envMappings: [],
  envMappingIds: [],
  agentScope: "all",
  agentIds: [],
  cpuRequest: "100m",
  memoryRequest: "256Mi",
  cpuLimit: "1",
  memoryLimit: "1Gi",
  workspaceSize: "1Gi",
  replicas: "1",
  allowWebSearch: false,
  allowWebFetch: false,
  allowGlab: false,
  allowGh: false,
  toolRules: [],
  tools: [],
};

/** Form values for an existing profile. */
export function valuesFromProfile(profile: WorkerProfile): WorkerFormValues {
  // Older installs stored `{}` here instead of a list; treat anything but a list as empty.
  const rawMappings: unknown = (profile as { envMappings?: unknown }).envMappings;
  const mappings = Array.isArray(rawMappings)
    ? (rawMappings as Array<{
        envVar?: string;
        connectionId?: string | null;
        secretKey?: string | null;
        secretRef?: string | null;
      }>)
    : [];
  const scoped = (profile as WorkerProfile & { agentScope?: string }).agentScope === "selected";
  const resources = ((profile as WorkerProfile & { resources?: Record<string, unknown> }).resources ??
    {}) as Resources;
  return {
    name: profile.name,
    harness: profile.harnessKind,
    target: profile.target,
    driver: profile.executionDriver,
    image: profile.image,
    tag: profile.imageTag,
    authSecret: profile.authSecretName ?? "",
    envMappings: mappings.map((m) => ({
      envVar: m.envVar ?? "",
      // The worker reads the connection first, so a row with one is a connection row.
      source: m.connectionId ? "connection" : "secret",
      connectionId: m.connectionId ?? "",
      secretKey: m.secretKey ?? "",
      ...(m.secretRef ? { secretRef: m.secretRef } : {}),
    })),
    envMappingIds: [],
    agentScope: scoped ? "selected" : "all",
    agentIds: profile.agentIds,
    cpuRequest: resources.requests?.cpu ?? "100m",
    memoryRequest: resources.requests?.memory ?? "256Mi",
    cpuLimit: resources.limits?.cpu ?? "1",
    memoryLimit: resources.limits?.memory ?? "1Gi",
    workspaceSize: resources.workspace?.sizeLimit ?? "1Gi",
    replicas: String(profile.replicas ?? 1),
    allowWebSearch: profile.allowWebSearch,
    allowWebFetch: profile.allowWebFetch,
    allowGlab: profile.allowGlab,
    allowGh: profile.allowGh,
    toolRules: toolRulesFrom(profile.nativeToolPermissions),
    tools: profile.tools ?? [],
  };
}

function resourcesFrom(values: WorkerFormValues) {
  return {
    requests: { cpu: values.cpuRequest || undefined, memory: values.memoryRequest || undefined },
    limits: { cpu: values.cpuLimit || undefined, memory: values.memoryLimit || undefined },
    workspace: { sizeLimit: values.workspaceSize || undefined },
  };
}

/** The request body for creating or updating a profile. Every field the form owns is sent. */
export function buildProfileBody(values: WorkerFormValues, editing: WorkerProfile | null) {
  return {
    name: values.name.trim(),
    harnessKind: values.harness,
    target: values.target,
    executionDriver: values.driver,
    image: values.image.trim(),
    imageTag: values.tag.trim(),
    agentScope: values.agentScope,
    agentIds: values.agentScope === "selected" ? values.agentIds : [],
    // `null` clears it: the API keeps the stored value of a field that is left out.
    authSecretName: values.authSecret.trim() || null,
    // Stored values are never sent back by the API. `null` keeps each one as it is; this
    // form does not edit them (they are set through the API or an import).
    env: Object.fromEntries(Object.keys(editing?.env ?? {}).map((name) => [name, null])),
    // One source per variable, so a stale secret key never rides along with a connection.
    envMappings: values.envMappings.map((m) =>
      m.source === "connection"
        ? { envVar: m.envVar.trim(), connectionId: m.connectionId || null, secretKey: null }
        : {
            envVar: m.envVar.trim(),
            connectionId: null,
            secretKey: m.secretKey.trim() || null,
            ...(m.secretRef ? { secretRef: m.secretRef } : {}),
          },
    ),
    envMappingIds: values.envMappingIds,
    allowWebSearch: values.allowWebSearch,
    allowWebFetch: values.allowWebFetch,
    allowGlab: values.allowGlab,
    allowGh: values.allowGh,
    nativeToolPermissions: toolRulesBody(values.toolRules),
    tools: values.tools,
    resources: resourcesFrom(values),
    replicas: Number(values.replicas),
  };
}

/** What a worker reads only when it starts: the list `update_profile` compares in the API. */
function startupFields(values: WorkerFormValues, editing: WorkerProfile, envMappingIds: string[]): string {
  const {
    name: _name,
    allowWebSearch: _search,
    allowWebFetch: _fetch,
    allowGlab: _glab,
    allowGh: _gh,
    nativeToolPermissions: _rules,
    ...startup
  } = buildProfileBody(values, editing);
  return JSON.stringify({ ...startup, envMappingIds: [...envMappingIds].sort() });
}

/**
 * True when a saved change needs the running worker restarted to take effect. The variable sets
 * attached to the setup load separately: `attached` is null until they are known.
 */
export function restartFieldsChanged(
  editing: WorkerProfile | null,
  values: WorkerFormValues,
  attached: string[] | null,
): boolean {
  if (!editing) return false;
  return (
    startupFields(values, editing, values.envMappingIds) !==
    startupFields(valuesFromProfile(editing), editing, attached ?? values.envMappingIds)
  );
}

/** What else changes when a setup moves to another target. */
export function targetChange(target: string): Partial<WorkerFormValues> {
  return target === "kubernetes"
    ? // Worker pods have no Docker socket, so Kubernetes always runs the process driver.
      { target, driver: "process" }
    : // Only Kubernetes runs replicas, and only there the form shows them.
      { target, replicas: "1" };
}
